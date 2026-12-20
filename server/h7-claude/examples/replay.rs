//! Replay a stream-json file (or stdin) through one session's parser.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};

use h7_claude::Parser;

fn main() -> io::Result<()> {
    match env::args_os().nth(1) {
        Some(path) => replay(BufReader::new(File::open(path)?)),
        None => replay(io::stdin().lock()),
    }
}

fn replay(input: impl BufRead) -> io::Result<()> {
    let mut parser = Parser::new();
    let mut output = io::stdout().lock();
    for line in input.split(b'\n') {
        // Match the stdout reader's handling of invalid UTF-8.
        for event in parser.line(&String::from_utf8_lossy(&line?)) {
            serde_json::to_writer(&mut output, &event)?;
            writeln!(output)?;
        }
        // No CLI is waiting for answers to control requests.
        drop(parser.take_replies());
    }
    Ok(())
}
