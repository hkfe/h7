//! The inline terminal. H7 does not take over the screen: finished
//! transcript cells are written into the terminal's own scrollback, and
//! only a small viewport at the bottom (live cell, working line, cards,
//! composer, footer) is redrawn. Mouse-wheel scrolling, selection and copy
//! stay the terminal's own.
//!
//! History goes above the viewport with plain newlines at the bottom of the
//! screen, which every terminal turns into scrollback; then the viewport
//! is repainted below it. Each frame is one write, inside a synchronized
//! update where the terminal supports it.

use std::io::{self, Write};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::queue;
use crossterm::style::Print;
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect, Size};
use ratatui::text::Line;

use super::wrap::wrap_hanging;

pub struct Term<W: Write> {
    out: CrosstermBackend<W>,
    screen: Size,
    /// Where the viewport is on the screen.
    viewport: Rect,
    /// What the viewport shows now.
    shown: Buffer,
    /// Where the cursor was left, on the screen.
    cursor: Position,
    cursor_shown: bool,
    /// The viewport must be cleared and repainted.
    dirty: bool,
}

impl<W: Write> Term<W> {
    /// A terminal of `screen` size whose cursor is at `cursor`: the
    /// viewport starts on that row (the next one if the row has text).
    pub fn new(out: W, screen: Size, cursor: Position) -> Term<W> {
        let y = if cursor.x > 0 { cursor.y + 1 } else { cursor.y };
        let viewport = Rect::new(0, y.min(screen.height), screen.width, 0);
        Term {
            out: CrosstermBackend::new(out),
            screen,
            viewport,
            shown: Buffer::empty(viewport),
            cursor: Position::new(0, viewport.y),
            cursor_shown: true,
            dirty: true,
        }
    }

    pub fn width(&self) -> u16 {
        self.screen.width
    }

    /// The tallest the viewport gets: one row is kept for history.
    pub fn max_height(&self) -> u16 {
        self.screen.height.saturating_sub(1).max(1)
    }

    #[cfg(test)]
    pub fn viewport(&self) -> Rect {
        self.viewport
    }

    /// Writes `history` into the scrollback above the viewport, then shows
    /// `lines` in the viewport with the cursor at `cursor` (relative to
    /// the viewport; `None` hides it).
    pub fn draw(
        &mut self,
        history: &[Line<'_>],
        lines: &[Line<'_>],
        cursor: Option<Position>,
    ) -> io::Result<()> {
        queue!(self.out, BeginSynchronizedUpdate)?;
        let height = (lines.len() as u16).clamp(1, self.max_height());
        if !history.is_empty() {
            let width = self.screen.width as usize;
            let rows: Vec<Line> = history
                .iter()
                .flat_map(|line| wrap_hanging(line, width))
                .collect();
            self.insert(&rows, height)?;
        }
        self.fit(height)?;
        let mut next = Buffer::empty(self.viewport);
        for (i, line) in lines.iter().take(height as usize).enumerate() {
            next.set_line(0, self.viewport.y + i as u16, line, self.viewport.width);
        }
        let diff = self.shown.diff(&next);
        if !diff.is_empty() {
            self.out.draw(diff.into_iter())?;
        }
        self.shown = next;
        self.place_cursor(cursor)?;
        queue!(self.out, EndSynchronizedUpdate)?;
        Write::flush(&mut self.out)
    }

    /// The terminal was resized; `cursor` is where the cursor is now, if
    /// it could be asked. Terminals that reflow move the viewport with its
    /// text, so it is found again from the cursor.
    pub fn resize(&mut self, screen: Size, cursor: Option<Position>) {
        let narrower = screen.width < self.screen.width;
        let rows_above: u16 = (self.viewport.y..self.cursor.y)
            .map(|row| {
                let used = self.used_width(row);
                if narrower && used > screen.width && screen.width > 0 {
                    used.div_ceil(screen.width)
                } else {
                    1
                }
            })
            .sum();
        let y = match cursor {
            Some(cursor) => cursor.y.saturating_sub(rows_above),
            None => self.viewport.y,
        };
        self.screen = screen;
        self.viewport = Rect::new(0, y.min(screen.height), screen.width, self.viewport.height);
        self.dirty = true;
    }

    /// Clears the viewport and leaves the cursor where it was, for the
    /// shell to go on below the chat.
    pub fn finish(&mut self) -> io::Result<()> {
        queue!(
            self.out,
            MoveTo(0, self.viewport.y),
            Clear(ClearType::FromCursorDown),
            Show
        )?;
        Write::flush(&mut self.out)
    }

    /// How many columns of a viewport row have text.
    fn used_width(&self, row: u16) -> u16 {
        let area = self.shown.area;
        if row < area.y || row >= area.bottom() {
            return 0;
        }
        (0..area.width)
            .rev()
            .find(|&x| self.shown[(x, row)].symbol() != " ")
            .map_or(0, |x| x + 1)
    }

    /// Writes `rows` above a viewport of `height`, scrolling the screen
    /// up as needed, in chunks that fit on the screen.
    fn insert(&mut self, rows: &[Line<'_>], height: u16) -> io::Result<()> {
        let room = self.screen.height.saturating_sub(height);
        if room == 0 {
            return Ok(());
        }
        let mut y = self.viewport.y.min(self.screen.height);
        for chunk in rows.chunks(room as usize) {
            let count = chunk.len() as u16;
            let bottom = y + count + height;
            if bottom > self.screen.height {
                let lift = bottom - self.screen.height;
                self.scroll_up(lift)?;
                y -= lift;
            }
            queue!(self.out, MoveTo(0, y), Clear(ClearType::FromCursorDown))?;
            let area = Rect::new(0, y, self.screen.width, count);
            let mut buffer = Buffer::empty(area);
            for (i, row) in chunk.iter().enumerate() {
                buffer.set_line(0, y + i as u16, row, area.width);
            }
            let blank = Buffer::empty(area);
            self.out.draw(blank.diff(&buffer).into_iter())?;
            y += count;
        }
        self.viewport.y = y;
        self.dirty = true;
        Ok(())
    }

    /// Gives the viewport `height` rows, moving the screen up if they do
    /// not fit below it, and clears it when anything changed.
    fn fit(&mut self, height: u16) -> io::Result<()> {
        let mut area = self.viewport;
        area.width = self.screen.width;
        area.y = area.y.min(self.screen.height);
        if !self.dirty && area.height == height && area == self.shown.area {
            return Ok(());
        }
        area.height = height;
        if area.bottom() > self.screen.height {
            let lift = area.bottom() - self.screen.height;
            self.scroll_up(lift)?;
            area.y -= lift;
        }
        queue!(
            self.out,
            MoveTo(0, area.y),
            Clear(ClearType::FromCursorDown)
        )?;
        self.viewport = area;
        self.shown = Buffer::empty(area);
        self.dirty = false;
        Ok(())
    }

    /// Scrolls the whole screen up by `rows`; the top rows go into the
    /// scrollback.
    fn scroll_up(&mut self, rows: u16) -> io::Result<()> {
        queue!(
            self.out,
            MoveTo(0, self.screen.height.saturating_sub(1)),
            Print("\n".repeat(rows as usize))
        )
    }

    fn place_cursor(&mut self, cursor: Option<Position>) -> io::Result<()> {
        let area = self.viewport;
        match cursor {
            Some(p) => {
                self.cursor = Position::new(
                    p.x.min(area.width.saturating_sub(1)),
                    area.y + p.y.min(area.height.saturating_sub(1)),
                );
                queue!(self.out, MoveTo(self.cursor.x, self.cursor.y))?;
                if !self.cursor_shown {
                    queue!(self.out, Show)?;
                    self.cursor_shown = true;
                }
            }
            None => {
                self.cursor = Position::new(0, area.y);
                if self.cursor_shown {
                    queue!(self.out, Hide)?;
                    self.cursor_shown = false;
                }
                queue!(self.out, MoveTo(self.cursor.x, self.cursor.y))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    /// Output the test reads back.
    #[derive(Clone, Default)]
    struct Shared(Rc<RefCell<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A terminal of 20x6 on a vt100 screen with scrollback.
    struct Screen {
        term: Term<Shared>,
        out: Shared,
        parser: vt100::Parser,
    }

    impl Screen {
        fn new(cursor_row: u16) -> Screen {
            let mut parser = vt100::Parser::new(6, 20, 100);
            // Shell output above the cursor.
            for i in 0..cursor_row {
                parser.process(format!("shell {i}\r\n").as_bytes());
            }
            let out = Shared::default();
            let term = Term::new(out.clone(), Size::new(20, 6), Position::new(0, cursor_row));
            Screen { term, out, parser }
        }

        fn draw(&mut self, history: &[&str], lines: &[&str]) {
            let history: Vec<Line> = history.iter().map(|s| Line::raw(*s)).collect();
            let lines: Vec<Line> = lines.iter().map(|s| Line::raw(*s)).collect();
            self.term
                .draw(&history, &lines, Some(Position::new(2, 0)))
                .unwrap();
            self.feed();
        }

        fn feed(&mut self) {
            let bytes = std::mem::take(&mut *self.out.0.borrow_mut());
            self.parser.process(&bytes);
        }

        fn rows(&self) -> Vec<String> {
            self.parser
                .screen()
                .rows(0, 20)
                .map(|r| r.trim_end().to_string())
                .collect()
        }

        /// Scrollback and screen, top to bottom.
        fn everything(&mut self) -> Vec<String> {
            self.parser.screen_mut().set_scrollback(usize::MAX);
            let back = self.parser.screen().scrollback();
            let mut all = Vec::new();
            for offset in (1..=back).rev() {
                self.parser.screen_mut().set_scrollback(offset);
                all.push(
                    self.parser
                        .screen()
                        .rows(0, 20)
                        .next()
                        .unwrap()
                        .trim_end()
                        .to_string(),
                );
            }
            self.parser.screen_mut().set_scrollback(0);
            all.extend(self.rows());
            all
        }
    }

    #[test]
    fn the_viewport_starts_below_the_shell_output() {
        let mut s = Screen::new(2);
        s.draw(&[], &["› hi", "footer"]);
        assert_eq!(s.rows(), ["shell 0", "shell 1", "› hi", "footer", "", ""]);
        assert_eq!(s.parser.screen().cursor_position(), (2, 2));
    }

    #[test]
    fn history_goes_above_the_viewport_and_into_scrollback() {
        let mut s = Screen::new(2);
        s.draw(&["one", "two"], &["›", "footer"]);
        assert_eq!(
            s.rows(),
            ["shell 0", "shell 1", "one", "two", "›", "footer"]
        );
        s.draw(&["three", "four", "five"], &["›", "footer"]);
        assert_eq!(s.rows(), ["two", "three", "four", "five", "›", "footer"]);
        assert_eq!(s.term.viewport().y, 4);
        assert_eq!(
            s.everything(),
            [
                "shell 0", "shell 1", "one", "two", "three", "four", "five", "›", "footer"
            ]
        );
    }

    #[test]
    fn more_history_than_the_screen_is_written_in_chunks() {
        let mut s = Screen::new(0);
        let many: Vec<String> = (0..15).map(|i| format!("line {i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        s.draw(&many, &["›", "footer"]);
        let all = s.everything();
        let expected: Vec<String> = (0..15).map(|i| format!("line {i}")).collect();
        assert_eq!(all[..15], expected[..]);
        assert_eq!(all[15..], ["›", "footer"]);
    }

    #[test]
    fn the_viewport_grows_up_and_shrinks_in_place() {
        let mut s = Screen::new(3);
        s.draw(&[], &["a", "b", "c", "d"]);
        assert_eq!(s.rows(), ["shell 1", "shell 2", "a", "b", "c", "d"]);
        s.draw(&[], &["x"]);
        assert_eq!(s.rows(), ["shell 1", "shell 2", "x", "", "", ""]);
    }

    #[test]
    fn long_history_lines_wrap_with_their_gutter() {
        let mut s = Screen::new(0);
        let line = Line::from(vec!["• ".into(), "aaaa bbbb cccc dddd eeee".into()]);
        s.term.draw(&[line], &[Line::raw("›")], None).unwrap();
        s.feed();
        assert_eq!(s.rows()[..3], ["• aaaa bbbb cccc", "  dddd eeee", "›"]);
    }

    #[test]
    fn after_a_resize_the_viewport_is_found_from_the_cursor() {
        let mut s = Screen::new(1);
        s.draw(&["one"], &["›", "footer"]);
        // The terminal moved the text up by one row (e.g. it got shorter).
        s.parser.screen_mut().set_size(5, 20);
        s.parser.process(b"\x1b[1;5r\x1b[5;1H\n\x1b[r");
        s.term.resize(Size::new(20, 5), Some(Position::new(2, 1)));
        s.draw(&[], &["›", "footer"]);
        assert_eq!(s.rows(), ["one", "›", "footer", "", ""]);
    }
}
