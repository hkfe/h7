//! `h7 wire dump`: frames to canonical JSON lines (Plan 1A's form) and back.
//!
//! Both directions stream: on an error, lines or frames already written stay
//! written and the count is not returned. `dump` stops at the first bad frame
//! instead of skipping it, because a stream that lost framing cannot resync.
//! `undump` accepts LF or CRLF line endings and skips blank or
//! whitespace-only lines, and drops a UTF-8 byte order mark at the start of
//! the input (Windows tools add one). It reads one whole line into memory at
//! a time and does not apply a frame limit to what it writes, so a huge line makes a
//! huge frame that a reader with a limit will refuse. Non-UTF-8 input is
//! `h7/wire_io`; a line that is not a valid envelope is `h7/wire_bad_envelope`.
//!
//! Both directions issue several small writes per envelope and flush once at
//! the end, so pass a `BufWriter` when `out` is a file or socket.

use std::io::{BufRead, Read, Write};

use h7_kernel::Envelope;

use crate::frame::{read_frame, write_frame};
use crate::{WireError, codec};

/// One canonical JSON line per frame; returns how many envelopes were written.
pub fn dump<R: Read, W: Write>(input: R, out: W, max_frame: usize) -> Result<u64, WireError> {
    dump_with(input, out, max_frame, Envelope::to_canonical_json)
}

/// Same, with a custom line renderer (Plan 5 renders typed payloads).
///
/// `render` must return a single line: output containing `\n` breaks the
/// one-line-per-frame contract that `undump` relies on.
pub fn dump_with<R, W, F>(
    input: R,
    mut out: W,
    max_frame: usize,
    mut render: F,
) -> Result<u64, WireError>
where
    R: Read,
    W: Write,
    F: FnMut(&Envelope) -> String,
{
    let mut input = std::io::BufReader::new(input);
    let mut count = 0;
    while let Some(frame) = read_frame(&mut input, max_frame)? {
        let env = codec::decode(&frame)?;
        let line = render(&env);
        debug_assert!(
            !line.contains('\n'),
            "dump_with renderer returned a newline"
        );
        writeln!(out, "{line}")?;
        count += 1;
    }
    out.flush()?;
    Ok(count)
}

/// Canonical JSON lines (blank lines skipped) to frames; returns the count.
pub fn undump<R: BufRead, W: Write>(input: R, mut out: W) -> Result<u64, WireError> {
    let mut count = 0;
    for (i, line) in input.lines().enumerate() {
        let line = line?;
        let mut line = line.as_str();
        if i == 0 {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let env = Envelope::from_canonical_json(line)?;
        write_frame(&mut out, &codec::encode(&env))?;
        count += 1;
    }
    out.flush()?;
    Ok(count)
}
