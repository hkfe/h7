use h7_backend_contract::{Line, LineBuffer};

fn text(lines: Vec<Line>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| match line {
            Line::Text(text) => text,
            Line::TooLong { len } => format!("<too long: {len}>"),
        })
        .collect()
}

#[test]
fn lines_are_split_on_newlines_whatever_the_chunks() {
    let input = b"one\r\ntwo\nthree";
    let mut whole = LineBuffer::new(LineBuffer::DEFAULT_MAX);
    let mut got = text(whole.push(input));
    got.extend(text(whole.finish().into_iter().collect()));
    assert_eq!(got, ["one", "two", "three"]);

    let mut bytewise = LineBuffer::new(LineBuffer::DEFAULT_MAX);
    let mut got = Vec::new();
    for byte in input {
        got.extend(text(bytewise.push(&[*byte])));
    }
    got.extend(text(bytewise.finish().into_iter().collect()));
    assert_eq!(got, ["one", "two", "three"]);
}

#[test]
fn a_line_over_the_limit_is_reported_not_kept() {
    let mut buffer = LineBuffer::new(4);
    assert_eq!(text(buffer.push(b"abcdefgh")), Vec::<String>::new());
    assert_eq!(text(buffer.push(b"ij\nok\n")), ["<too long: 10>", "ok"]);
}

#[test]
fn invalid_utf8_is_replaced_and_finish_is_empty_after_a_newline() {
    let mut buffer = LineBuffer::new(64);
    assert_eq!(text(buffer.push(b"a\xffb\n")), ["a\u{fffd}b"]);
    assert_eq!(buffer.finish(), None);
}

#[test]
fn the_limit_does_not_count_the_line_end() {
    let mut buffer = LineBuffer::new(4);
    assert_eq!(
        text(buffer.push(b"abcd\r\nabcd\nabcde\r\nabcde\n")),
        ["abcd", "abcd", "<too long: 6>", "<too long: 5>"]
    );
    assert_eq!(text(buffer.push(b"abcd\r")), Vec::<String>::new());
    assert_eq!(text(buffer.finish().into_iter().collect()), ["abcd"]);
}
