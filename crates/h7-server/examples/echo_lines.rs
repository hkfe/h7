//! Test helper for `backend::process`: a stand-in for an agent CLI.
//!
//! Prints `{"ready":true}`, then echoes every stdin line to stdout. Special lines:
//! - `quit`: exit with code 3.
//! - `stderr <text>`: also write `<text>` to stderr.
//! - `linger`: keep running for a minute after stdin closes, instead of exiting 0.
//!
//! With an argument, appends a byte to that file every 50 ms while running, so
//! a test can tell whether the process is still alive.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, Write};
use std::time::Duration;

fn main() {
    if let Some(path) = std::env::args().nth(1) {
        let beat = move || {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap();
            file.write_all(b".").unwrap();
        };
        // The first beat lands before the ready line.
        beat();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(50));
                beat();
            }
        });
    }
    let mut out = std::io::stdout().lock();
    writeln!(out, "{{\"ready\":true}}").unwrap();
    out.flush().unwrap();
    let mut linger = false;
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        writeln!(out, "{line}").unwrap();
        out.flush().unwrap();
        if line == "quit" {
            std::process::exit(3);
        } else if line == "linger" {
            linger = true;
        } else if let Some(text) = line.strip_prefix("stderr ") {
            eprintln!("{text}");
        }
    }
    if linger {
        std::thread::sleep(Duration::from_secs(60));
    }
}
