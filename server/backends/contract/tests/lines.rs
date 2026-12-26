use h7_backend_contract::{Line, LineBuffer};

fn text(lines: impl IntoIterator<Item = Line>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| match line {
            Line::Text(text) => text,
            Line::TooLong { len } => format!("<too long: {len}>"),
        })
        .collect()
}

/// One framing case: the line limit, each push with the lines it hands
/// over, then what `finish` hands over.
struct Case {
    max: usize,
    pushes: &'static [(&'static [u8], &'static [&'static str])],
    finish: Option<&'static str>,
}

#[test]
fn line_buffer_frames_lines() {
    let cases = [
        // Split on `\n`, with a `\r` before it dropped; a partial last
        // line is read at finish.
        Case {
            max: LineBuffer::DEFAULT_MAX,
            pushes: &[(b"one\r\ntwo\nthree", &["one", "two"])],
            finish: Some("three"),
        },
        // A line over the limit is reported with its length, not kept,
        // even when it spans pushes.
        Case {
            max: 4,
            pushes: &[(b"abcdefgh", &[]), (b"ij\nok\n", &["<too long: 10>", "ok"])],
            finish: None,
        },
        // Invalid UTF-8 is replaced; nothing is left after a newline.
        Case {
            max: 64,
            pushes: &[(b"a\xffb\n", &["a\u{fffd}b"])],
            finish: None,
        },
        // The limit does not count the line end, but a too-long length does.
        Case {
            max: 4,
            pushes: &[
                (
                    b"abcd\r\nabcd\nabcde\r\nabcde\n",
                    &["abcd", "abcd", "<too long: 6>", "<too long: 5>"],
                ),
                (b"abcd\r", &[]),
            ],
            finish: Some("abcd"),
        },
        // A line exactly at the limit is kept.
        Case {
            max: 3,
            pushes: &[
                (b"abc\nabc\r\nabcd\n", &["abc", "abc", "<too long: 4>"]),
                (b"abc", &[]),
            ],
            finish: Some("abc"),
        },
        // A limit of zero keeps only empty lines.
        Case {
            max: 0,
            pushes: &[(b"\n\r\nx\n", &["", "", "<too long: 1>"])],
            finish: None,
        },
        // A dropped last line is reported at finish.
        Case {
            max: 2,
            pushes: &[(b"ok\nabcdef", &["ok"])],
            finish: Some("<too long: 6>"),
        },
    ];
    for (n, case) in cases.iter().enumerate() {
        let mut buffer = LineBuffer::new(case.max);
        let mut all = Vec::new();
        for (bytes, lines) in case.pushes {
            let got = text(buffer.push(bytes));
            assert_eq!(got, *lines, "case {n}");
            all.extend(got);
        }
        let last = text(buffer.finish());
        assert_eq!(last.first().map(String::as_str), case.finish, "case {n}");
        assert_eq!(buffer.finish(), None, "case {n}: a second finish");
        all.extend(last);

        // Byte by byte, the same lines come out.
        let mut bytewise = LineBuffer::new(case.max);
        let mut got = Vec::new();
        for (bytes, _) in case.pushes {
            for byte in *bytes {
                got.extend(text(bytewise.push(&[*byte])));
            }
        }
        got.extend(text(bytewise.finish()));
        assert_eq!(got, all, "case {n}: byte by byte");
    }
}
