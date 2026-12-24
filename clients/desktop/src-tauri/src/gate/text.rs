//! Text of the server, the agent or the page as a system dialog shows it:
//! nothing in it hides, or passes for the dialog's own words.

use std::fmt::Write as _;

/// How much a dialog shows of a folder, a title or a rule, in characters.
pub(super) const FOLDER: usize = 300;
/// What a new line takes of the room.
pub(super) const LINE: usize = 50;

/// A text as a dialog shows it.
pub(super) struct Shown {
    pub(super) text: String,
    pub(super) cut: bool,
}

/// `text` in at most about `room` characters, every line of it after a bar,
/// so none passes for the dialog's own words. What is too long keeps its
/// start and its end, and says how much is missing between.
pub(super) fn quoted(text: &str, room: usize) -> Shown {
    let bar = |text: &str| format!("│ {}", text.replace('\n', "\n│ "));
    let (whole, len) = take(text.chars(), room);
    if len == text.len() {
        return Shown {
            text: bar(&whole.concat()),
            cut: false,
        };
    }
    let (head, start) = take(text.chars(), room * 2 / 3);
    let rest = &text[start..];
    let (mut tail, len) = take(rest.chars().rev(), room / 3);
    tail.reverse();
    let missing = rest[..rest.len() - len].chars().count();
    Shown {
        text: format!(
            "{}\n[{missing} characters are not shown]\n{}",
            bar(&head.concat()),
            bar(&tail.concat())
        ),
        cut: true,
    }
}

/// `text` on one line, cut at its end.
pub(super) fn inline(text: &str, room: usize) -> String {
    let (head, len) = take(text.chars(), room);
    let mut line = head.concat().replace('\n', "<U+000A>");
    let missing = text[len..].chars().count();
    if missing > 0 {
        let _ = write!(line, " [{missing} characters are not shown]");
    }
    line
}

/// The first of `chars` that fit in `room` as they are shown, and how many
/// bytes of text they are.
fn take(chars: impl Iterator<Item = char>, room: usize) -> (Vec<String>, usize) {
    let (mut shown, mut used, mut bytes) = (Vec::new(), 0, 0);
    let mut chars = chars.peekable();
    while let Some(c) = chars.next() {
        let mut n = 1;
        // A long run of nothing would push what follows out of sight.
        while (c == ' ' || hidden(c)) && chars.next_if_eq(&c).is_some() {
            n += 1;
        }
        let piece = match c {
            ' ' if n > 8 => format!("[{n} spaces]"),
            ' ' => " ".repeat(n),
            '\t' => "⇥".into(),
            _ if !hidden(c) => c.to_string(),
            _ if n == 1 => format!("<U+{:04X}>", u32::from(c)),
            _ => format!("<U+{:04X} ×{n}>", u32::from(c)),
        };
        used += if c == '\n' {
            LINE
        } else {
            piece.chars().count()
        };
        if used > room {
            break;
        }
        bytes += n * c.len_utf8();
        shown.push(piece);
    }
    (shown, bytes)
}

/// A character that shows as nothing, as a space, or that changes the
/// order of the others (bidi): it is written as its number.
fn hidden(c: char) -> bool {
    if matches!(c, '\n' | '\t') {
        return false;
    }
    c.is_control()
        || (c.is_whitespace() && c != ' ')
        || matches!(u32::from(c),
            0x00AD | 0x034F | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F
            | 0x0890..=0x0891 | 0x08E2 | 0x115F..=0x1160 | 0x17B4..=0x17B5
            | 0x180B..=0x180F | 0x200B..=0x200F | 0x2028..=0x202E
            | 0x2060..=0x206F | 0x2800 | 0x3164 | 0xE000..=0xF8FF
            | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFFC
            | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A | 0xE0000..=0x10_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_cannot_pass_for_the_dialog_s_or_hide_a_part() {
        let show = |text: &str| quoted(text, 1400).text;
        assert_eq!(
            show("ls\n\nIn the folder\n/safe"),
            "│ ls\n│ \n│ In the folder\n│ /safe"
        );
        assert_eq!(
            show("a\u{202e}b\u{200b}c\r"),
            "│ a<U+202E>b<U+200B>c<U+000D>"
        );
        assert_eq!(
            show("a\u{2066}\u{a0}\u{1b}[2K"),
            "│ a<U+2066><U+00A0><U+001B>[2K"
        );
        assert_eq!(show("a\u{e0041}\u{2029}"), "│ a<U+E0041><U+2029>");
        let gap = format!("ls{};rm", " ".repeat(500));
        assert_eq!(show(&gap), "│ ls[500 spaces];rm");
        let gap = format!("ls{};rm", "\u{3164}".repeat(9000));
        assert_eq!(show(&gap), "│ ls<U+3164 ×9000>;rm");
        assert_eq!(show("naïve 日本 😀"), "│ naïve 日本 😀");
        // Counted right, and never cut inside a character.
        let shown = quoted(&"é".repeat(1000), 300);
        assert!(shown.cut && shown.text.contains("[700 characters are not shown]"));
        assert_eq!(inline("a\nb", 60), "a<U+000A>b");
    }
}
