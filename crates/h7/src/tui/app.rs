//! The TUI state model.

use unicode_segmentation::UnicodeSegmentation;

use super::transcript::display_width;

/// The input box: a text buffer with a cursor and a history of sent inputs.
#[derive(Debug, Clone, Default)]
struct Input {
    text: String,
    /// Byte offset into `text`, always on a grapheme boundary.
    cursor: usize,
    /// Sent inputs, oldest first.
    history: Vec<String>,
    /// The history entry shown, while browsing it.
    browsing: Option<usize>,
    /// What was typed before browsing started, restored after the newest entry.
    draft: String,
}

impl Input {
    fn text(&self) -> &str {
        &self.text
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The lines of the input; an empty input has one empty line.
    fn lines(&self) -> Vec<&str> {
        self.text.split('\n').collect()
    }

    /// (line, column in display cells) of the cursor.
    fn cursor(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor];
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let line = before.matches('\n').count();
        (line, display_width(&before[line_start..]))
    }

    /// Inserts text at the cursor; `\r\n` and `\r` become `\n`.
    fn insert_str(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &text);
        // A combining mark typed after a letter joins its grapheme: the
        // cursor goes to the end of that grapheme.
        self.cursor = self.boundary_at_or_after(self.cursor + text.len());
        self.browsing = None;
    }

    fn insert_char(&mut self, c: char) {
        self.insert_str(c.encode_utf8(&mut [0; 4]));
    }

    fn newline(&mut self) {
        self.insert_str("\n");
    }

    fn backspace(&mut self) {
        let start = self.prev_boundary(self.cursor);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.browsing = None;
    }

    fn delete(&mut self) {
        let end = self.next_boundary(self.cursor);
        self.text.replace_range(self.cursor..end, "");
        self.browsing = None;
    }

    fn left(&mut self) {
        self.cursor = self.prev_boundary(self.cursor);
    }

    fn right(&mut self) {
        self.cursor = self.next_boundary(self.cursor);
    }

    /// To the start of the cursor's line.
    fn home(&mut self) {
        self.cursor = self.line_start(self.cursor);
    }

    /// To the end of the cursor's line.
    fn end(&mut self) {
        self.cursor = self.line_end(self.cursor);
    }

    fn word_left(&mut self) {
        while self.cursor > 0 && self.grapheme_before().is_some_and(is_space) {
            self.left();
        }
        while self.cursor > 0 && self.grapheme_before().is_some_and(|g| !is_space(g)) {
            self.left();
        }
    }

    fn word_right(&mut self) {
        let len = self.text.len();
        while self.cursor < len && self.grapheme_after().is_some_and(is_space) {
            self.right();
        }
        while self.cursor < len && self.grapheme_after().is_some_and(|g| !is_space(g)) {
            self.right();
        }
    }

    /// Older history entry when the input is one line (or a history entry is
    /// shown), else the line above.
    fn up(&mut self) {
        if self.browsing.is_none() && self.text.contains('\n') {
            let start = self.line_start(self.cursor);
            if start > 0 {
                self.move_to_line_above_or_below(start - 1);
            }
            return;
        }
        let index = match self.browsing {
            Some(index) => index.saturating_sub(1),
            None if self.history.is_empty() => return,
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
        };
        self.show(index);
    }

    /// Newer history entry (or back to the draft) when the input is one line
    /// (or a history entry is shown), else the line below.
    fn down(&mut self) {
        if self.browsing.is_none() && self.text.contains('\n') {
            let end = self.line_end(self.cursor);
            if end < self.text.len() {
                self.move_to_line_above_or_below(end + 1);
            }
            return;
        }
        match self.browsing {
            None => {}
            Some(index) if index + 1 < self.history.len() => self.show(index + 1),
            Some(_) => {
                self.text = std::mem::take(&mut self.draft);
                self.cursor = self.text.len();
                self.browsing = None;
            }
        }
    }

    /// Empties the input without recording it.
    fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.browsing = None;
    }

    /// Empties the input and returns its text, adding it to the history
    /// unless it is blank or repeats the newest entry.
    fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        self.clear();
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        text
    }

    fn show(&mut self, index: usize) {
        if let Some(entry) = self.history.get(index) {
            self.text = entry.clone();
            self.cursor = self.text.len();
            self.browsing = Some(index);
        }
    }

    /// Moves the cursor onto the line holding byte `target`, at the display
    /// column it has now (or the end of that line, if shorter), never inside
    /// a grapheme.
    fn move_to_line_above_or_below(&mut self, target: usize) {
        let (_, column) = self.cursor();
        let start = self.line_start(target);
        let end = self.line_end(target);
        let mut position = start;
        let mut used = 0;
        for (offset, grapheme) in self.text[start..end].grapheme_indices(true) {
            let w = display_width(grapheme);
            if used + w > column {
                break;
            }
            used += w;
            position = start + offset + grapheme.len();
        }
        self.cursor = position;
    }

    fn line_start(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, at: usize) -> usize {
        self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |i| at + i)
    }

    fn prev_boundary(&self, at: usize) -> usize {
        self.text[..at]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, at: usize) -> usize {
        self.text[at..]
            .graphemes(true)
            .next()
            .map_or(self.text.len(), |g| at + g.len())
    }

    /// The first grapheme boundary at or after byte `at`.
    fn boundary_at_or_after(&self, at: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .find(|&i| i >= at)
            .unwrap_or(self.text.len())
    }

    fn grapheme_before(&self) -> Option<&str> {
        self.text[..self.cursor].graphemes(true).next_back()
    }

    fn grapheme_after(&self) -> Option<&str> {
        self.text[self.cursor..].graphemes(true).next()
    }
}

fn is_space(grapheme: &str) -> bool {
    grapheme.chars().all(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Input {
        let mut input = Input::default();
        input.insert_str(text);
        input
    }

    /// The cursor sits on a grapheme boundary.
    fn assert_on_boundary(input: &Input) {
        let text = input.text();
        let ok = input.cursor == text.len()
            || text.grapheme_indices(true).any(|(i, _)| i == input.cursor);
        assert!(ok, "cursor {} inside a grapheme of {text:?}", input.cursor);
    }

    #[test]
    fn typing_inserts_at_the_cursor() {
        let mut input = typed("helo");
        input.left();
        input.insert_char('l');
        assert_eq!(input.text(), "hello");
        assert_eq!(input.cursor(), (0, 4));
        input.end();
        input.insert_char('!');
        assert_eq!(input.text(), "hello!");
        assert_eq!(input.cursor(), (0, 6));
    }

    #[test]
    fn newline_splits_lines_and_the_cursor_follows() {
        let mut input = typed("ab");
        input.left();
        input.newline();
        assert_eq!(input.lines(), ["a", "b"]);
        assert_eq!(input.cursor(), (1, 0));
        input.end();
        assert_eq!(input.cursor(), (1, 1));
        input.home();
        input.left();
        assert_eq!(input.cursor(), (0, 1));
    }

    #[test]
    fn backspace_and_delete_remove_whole_graphemes() {
        let mut input = typed("ae\u{301}👍🏽b");
        input.backspace();
        assert_eq!(input.text(), "ae\u{301}👍🏽");
        input.backspace();
        assert_eq!(input.text(), "ae\u{301}");
        input.home();
        input.delete();
        assert_eq!(input.text(), "e\u{301}");
        input.delete();
        assert_eq!(input.text(), "");
        input.delete();
        input.backspace();
        assert_eq!(input.text(), "");
        assert_eq!(input.cursor(), (0, 0));
    }

    #[test]
    fn backspace_at_a_line_start_joins_lines() {
        let mut input = typed("a\nb");
        input.home();
        input.backspace();
        assert_eq!(input.text(), "ab");
        assert_eq!(input.cursor(), (0, 1));
    }

    #[test]
    fn left_and_right_step_over_graphemes_and_stop_at_the_ends() {
        let mut input = typed("你e\u{301}");
        assert_eq!(input.cursor(), (0, 3));
        input.left();
        assert_eq!(input.cursor(), (0, 2));
        assert_on_boundary(&input);
        input.left();
        input.left();
        assert_eq!(input.cursor(), (0, 0));
        input.right();
        assert_eq!(input.cursor(), (0, 2));
        input.right();
        input.right();
        assert_eq!(input.cursor(), (0, 3));
    }

    #[test]
    fn home_and_end_stay_on_the_cursor_line() {
        let mut input = typed("one\ntwo\nthree");
        input.up();
        assert_eq!(input.cursor(), (1, 3));
        input.home();
        assert_eq!(input.cursor(), (1, 0));
        input.end();
        assert_eq!(input.cursor(), (1, 3));
    }

    #[test]
    fn word_movement_skips_spaces_then_a_word() {
        let mut input = typed("cargo test  -p h7");
        input.word_left();
        assert_eq!(input.cursor(), (0, 15));
        input.word_left();
        assert_eq!(input.cursor(), (0, 12));
        input.word_left();
        input.word_left();
        assert_eq!(input.cursor(), (0, 0));
        input.word_left();
        assert_eq!(input.cursor(), (0, 0));
        input.word_right();
        assert_eq!(input.cursor(), (0, 5));
        input.word_right();
        assert_eq!(input.cursor(), (0, 10));
        input.word_right();
        input.word_right();
        input.word_right();
        assert_eq!(input.cursor(), (0, 17));
    }

    #[test]
    fn paste_inserts_many_lines_and_normalises_line_ends() {
        let mut input = typed("[]");
        input.left();
        input.insert_str("a\r\nb\rc\nd");
        assert_eq!(input.text(), "[a\nb\nc\nd]");
        assert_eq!(input.cursor(), (3, 1));
    }

    #[test]
    fn up_and_down_on_several_lines_move_between_them() {
        let mut input = typed("long line\nab");
        input.up();
        assert_eq!(input.cursor(), (0, 2));
        input.end();
        input.down();
        assert_eq!(input.cursor(), (1, 2));
        // The column is a display column: a wide character is not split.
        let mut input = typed("你好\nabc");
        input.end();
        input.left();
        input.up();
        assert_eq!(input.cursor(), (0, 2));
    }

    #[test]
    fn history_browses_sent_inputs_and_restores_the_draft() {
        let mut input = Input::default();
        for sent in ["first", "second"] {
            input.insert_str(sent);
            assert_eq!(input.take(), sent);
        }
        assert!(input.is_empty());
        input.insert_str("dra");
        input.up();
        assert_eq!(input.text(), "second");
        assert_eq!(input.cursor(), (0, 6));
        input.up();
        assert_eq!(input.text(), "first");
        input.up();
        assert_eq!(input.text(), "first");
        input.down();
        assert_eq!(input.text(), "second");
        input.down();
        assert_eq!(input.text(), "dra");
        input.down();
        assert_eq!(input.text(), "dra");
    }

    #[test]
    fn history_skips_blank_and_repeated_inputs() {
        let mut input = Input::default();
        for sent in ["same", "same", "   "] {
            input.insert_str(sent);
            input.take();
        }
        input.up();
        assert_eq!(input.text(), "same");
        input.up();
        assert_eq!(input.text(), "same");
        input.down();
        assert_eq!(input.text(), "");
    }

    #[test]
    fn clear_empties_without_recording() {
        let mut input = typed("gone");
        input.clear();
        assert!(input.is_empty());
        assert_eq!(input.cursor(), (0, 0));
        input.up();
        assert!(input.is_empty());
    }

    #[test]
    fn the_cursor_never_leaves_a_grapheme_boundary() {
        let mut input = typed("a👍🏽 e\u{301}\n你 x");
        let moves: [fn(&mut Input); 9] = [
            Input::left,
            Input::right,
            Input::word_left,
            Input::word_right,
            Input::home,
            Input::end,
            Input::up,
            Input::down,
            Input::backspace,
        ];
        for round in 0..40 {
            moves[round % moves.len()](&mut input);
            assert_on_boundary(&input);
            if round % 7 == 0 {
                input.insert_char('\u{301}');
                assert_on_boundary(&input);
            }
        }
    }
}
