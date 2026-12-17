//! A stand-in for command-line tools in tests (`gh`, `git`): copy it as
//! `gh.exe` (or `gh`) into a folder on the test's `PATH`.
//!
//! It appends `{"cmd", "args", "input", "cwd"}` to `fake-cli.log` in its
//! working folder (`input`: what came on stdin), then answers from
//! `fake-cli.json` there: the entry whose key is the longest prefix of
//! `<cmd> <args...>` (`"gh issue create"`, `"git"`), as
//! `{"stdout", "stderr", "code", "sleep_ms", "mkdir_arg"}`. `mkdir_arg`
//! creates the folder its argument names (by index), as `git worktree add`
//! would. Without an entry it prints nothing and exits 0.

use std::fs::OpenOptions;
use std::io::{Read, Write};

use serde_json::{Value, json};

fn main() {
    let cmd = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    if let Ok(mut log) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-cli.log")
    {
        let line = json!({"cmd": cmd, "args": args, "input": input, "cwd": cwd});
        let _ = writeln!(log, "{line}");
    }
    let setup: Value = std::fs::read_to_string("fake-cli.json")
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let line = std::iter::once(cmd.clone())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let entry = setup
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| line == **key || line.starts_with(&format!("{key} ")))
        .max_by_key(|(key, _)| key.len())
        .map(|(_, v)| v.clone())
        .unwrap_or(Value::Null);
    if let Some(ms) = entry["sleep_ms"].as_u64() {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    if let Some(dir) = entry["mkdir_arg"]
        .as_u64()
        .and_then(|i| args.get(i as usize))
    {
        let _ = std::fs::create_dir_all(dir);
    }
    print!("{}", entry["stdout"].as_str().unwrap_or(""));
    eprint!("{}", entry["stderr"].as_str().unwrap_or(""));
    let _ = std::io::stdout().flush();
    std::process::exit(entry["code"].as_i64().unwrap_or(0) as i32);
}
