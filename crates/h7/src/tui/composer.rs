//! The multi-line input at the bottom.

use unicode_width::UnicodeWidthChar;

#[derive(Debug, Default)]
pub struct Composer {
    text: String,
    /// Byte offset of the cursor in `text`.
    cursor: usize,
    /// Messages sent, oldest first, for Up/Down recall.
    sent: Vec<String>,
    /// Position in `sent` while recalling.
    recall: Option<usize>,
}

impl Composer {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn set(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.text.len();
        self.recall = None;
    }

    /// Takes the text out (to send it) and remembers it for recall.
    pub fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.recall = None;
        if !text.trim().is_empty() {
            self.sent.push(text.clone());
        }
        text
    }

    pub fn clear(&mut self) {
        self.set("");
    }

    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }

    pub fn backspace(&mut self) {
        if let Some(prev) = self.prev_boundary() {
            self.text.replace_range(prev..self.cursor, "");
            self.cursor = prev;
        }
    }

    pub fn delete(&mut self) {
        if let Some(next) = self.next_boundary() {
            self.text.replace_range(self.cursor..next, "");
        }
    }

    pub fn left(&mut self) {
        if let Some(prev) = self.prev_boundary() {
            self.cursor = prev;
        }
    }

    pub fn right(&mut self) {
        if let Some(next) = self.next_boundary() {
            self.cursor = next;
        }
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i);
    }

    /// Up: the line above, or the previous sent message on the first line.
    pub fn up(&mut self) {
        let start = self.line_start();
        if start == 0 {
            self.recall_step(-1);
            return;
        }
        let column = self.text[start..self.cursor].chars().count();
        let above = self.text[..start - 1].rfind('\n').map_or(0, |i| i + 1);
        self.cursor = column_offset(&self.text, above, column);
    }

    /// Down: the line below, or the next sent message on the last line.
    pub fn down(&mut self) {
        let Some(newline) = self.text[self.cursor..].find('\n') else {
            self.recall_step(1);
            return;
        };
        let column = self.text[self.line_start()..self.cursor].chars().count();
        self.cursor = column_offset(&self.text, self.cursor + newline + 1, column);
    }

    fn recall_step(&mut self, step: isize) {
        if self.sent.is_empty() || (self.recall.is_none() && (step > 0 || !self.text.is_empty())) {
            return;
        }
        let last = self.sent.len() - 1;
        let next = match self.recall {
            None => Some(last),
            Some(i) if step < 0 => Some(i.saturating_sub(1)),
            Some(i) if i < last => Some(i + 1),
            Some(_) => None,
        };
        self.recall = next;
        self.text = next.map(|i| self.sent[i].clone()).unwrap_or_default();
        self.cursor = self.text.len();
    }

    /// The text wrapped to `width`, and the cursor's (row, column).
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut rows = vec![String::new()];
        let mut used = 0;
        let mut cursor = (0, 0);
        for (offset, c) in self.text.char_indices().chain([(self.text.len(), '\0')]) {
            if offset == self.cursor {
                if used >= width {
                    rows.push(String::new());
                    used = 0;
                }
                cursor = (rows.len() - 1, used);
            }
            if c == '\0' {
                break;
            }
            if c == '\n' {
                rows.push(String::new());
                used = 0;
                continue;
            }
            let w = c.width().unwrap_or(0);
            if used + w > width {
                rows.push(String::new());
                used = 0;
            }
            if let Some(row) = rows.last_mut() {
                row.push(c);
            }
            used += w;
        }
        (rows, cursor)
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn prev_boundary(&self) -> Option<usize> {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
    }

    fn next_boundary(&self) -> Option<usize> {
        self.text[self.cursor..]
            .chars()
            .next()
            .map(|c| self.cursor + c.len_utf8())
    }
}

/// The byte offset `column` characters into the line starting at `start`,
/// or the line's end.
fn column_offset(text: &str, start: usize, column: usize) -> usize {
    let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    text[start..line_end]
        .char_indices()
        .nth(column)
        .map_or(line_end, |(i, _)| start + i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_at_the_cursor_across_lines() {
        let mut c = Composer::default();
        c.insert("héllo");
        c.left();
        c.backspace();
        assert_eq!(c.text(), "hélo");
        c.insert("\r\nworld");
        assert_eq!(c.text(), "hél\nworldo");
        c.up();
        c.home();
        c.delete();
        assert_eq!(c.text(), "él\nworldo");
        c.down();
        c.end();
        c.insert("!");
        assert_eq!(c.text(), "él\nworldo!");
    }

    #[test]
    fn up_on_an_empty_composer_recalls_sent_messages() {
        let mut c = Composer::default();
        c.insert("first");
        assert_eq!(c.take(), "first");
        c.insert("second");
        c.take();
        c.up();
        assert_eq!(c.text(), "second");
        c.up();
        assert_eq!(c.text(), "first");
        c.down();
        assert_eq!(c.text(), "second");
        c.down();
        assert_eq!(c.text(), "");
    }

    #[test]
    fn layout_wraps_and_places_the_cursor() {
        let mut c = Composer::default();
        c.insert("abcdef\ngh");
        let (rows, cursor) = c.layout(4);
        assert_eq!(rows, ["abcd", "ef", "gh"]);
        assert_eq!(cursor, (2, 2));
        c.set("abcd");
        assert_eq!(c.layout(4).1, (1, 0));
    }
}
