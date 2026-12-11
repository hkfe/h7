//! Test helper for `backend::process`: a stand-in for an agent CLI.
//!
//! Prints `{"ready":true}`, then echoes every stdin line to stdout. Special lines:
//! - `quit`: exit with code 3.
//! - `stderr <text>`: also write `<text>` to stderr.
//! - `linger`: keep running for a minute after stdin closes, instead of exiting 0.
//! - `deaf`: stop reading stdin and keep running for a minute.
//! - `burst <n>`: print `line 0` to `line <n-1>`, then exit with code 0.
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
        } else if line == "deaf" {
            std::thread::sleep(Duration::from_secs(60));
            return;
        } else if let Some(n) = line.strip_prefix("burst ") {
            for i in 0..n.parse::<u32>().unwrap() {
                writeln!(out, "line {i}").unwrap();
            }
            out.flush().unwrap();
            std::process::exit(0);
        } else if let Some(text) = line.strip_prefix("stderr ") {
            eprintln!("{text}");
        }
    }
    if linger {
        std::thread::sleep(Duration::from_secs(60));
    }
}
