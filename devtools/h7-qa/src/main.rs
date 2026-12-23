//! `h7-qa`: drives a real `h7-server` from TOML scenarios or stdin.
//! Never installed, never released.
//!
//! ```text
//! h7-qa run PATH... [--server BIN] [--json] [--keep] [--filter TEXT]
//! h7-qa repl [--home DIR] [--client NAME]... [--server BIN]
//! h7-qa record TRACE [--conn N] [--name NAME] [--reviewed --out FILE]
//! h7-qa golden [DIR] [--check [--out DIR]] [--repeat N] [--server BIN] [--filter TEXT]
//! h7-qa perf [--rounds N] [--plugins N] [--json]
//! h7-qa startup [--server BIN] [--rounds N] [--json]
//! ```
//!
//! PATH is a scenario file or a folder of them (`protocol/conformance`,
//! `qa/scenarios/smoke`). It exits 0 when every scenario passed. `perf`
//! times the plugin startup budget and exits 1 when it is over; `startup`
//! times a real server's cold and warm start to its first frame, and
//! exits 1 when either is over its budget.

mod golden;
mod matcher;
mod perf;
mod record;
mod repl;
mod runner;
mod scenario;
mod spawn;
mod startup;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: h7-qa run PATH... [--server BIN] [--json] [--keep] [--filter TEXT]
       h7-qa repl [--home DIR] [--client NAME]... [--server BIN]
       h7-qa record TRACE [--conn N] [--name NAME] [--reviewed --out FILE]
       h7-qa golden [DIR] [--check [--out DIR]] [--repeat N] [--server BIN] [--filter TEXT]
       h7-qa perf [--rounds N] [--plugins N] [--json]
       h7-qa startup [--server BIN] [--rounds N] [--json]";

struct Args {
    paths: Vec<PathBuf>,
    server: Option<PathBuf>,
    json: bool,
    keep: bool,
    filter: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    if command != "run" {
        return Err(format!("unknown command {command}\n{USAGE}"));
    }
    let mut parsed = Args {
        paths: Vec::new(),
        server: None,
        json: false,
        keep: false,
        filter: None,
    };
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let mut value = |name: &str| (rest.next().cloned()).ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--server" => parsed.server = Some(PathBuf::from(value("--server")?)),
            "--filter" => parsed.filter = Some(value("--filter")?),
            "--json" => parsed.json = true,
            "--keep" => parsed.keep = true,
            flag if flag.starts_with("--") => return Err(format!("unknown flag {flag}\n{USAGE}")),
            path => parsed.paths.push(PathBuf::from(path)),
        }
    }
    if parsed.paths.is_empty() {
        return Err(USAGE.into());
    }
    Ok(parsed)
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some((command, rest)) = args.split_first()
        && command == "repl"
    {
        return repl::run(rest).await;
    }
    if let Some((command, rest)) = args.split_first()
        && command == "golden"
    {
        return golden::run(rest).await;
    }
    if let Some((command, rest)) = args.split_first()
        && command == "perf"
    {
        return perf::run(rest);
    }
    if let Some((command, rest)) = args.split_first()
        && command == "startup"
    {
        return startup::run(rest).await;
    }
    if let Some((command, rest)) = args.split_first()
        && command == "record"
    {
        return match record::run(rest) {
            Ok(out) => {
                println!(
                    "wrote {} (read it before you share it: it holds what was typed)",
                    out.display()
                );
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("h7-qa record: {why}");
                ExitCode::from(2)
            }
        };
    }
    let args = match parse(&args) {
        Ok(args) => args,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    let files = match scenario::files(&args.paths) {
        Ok(files) => files,
        Err(why) => {
            eprintln!("h7-qa: {why}");
            return ExitCode::from(2);
        }
    };
    let bins = match spawn::Bins::find(args.server.clone()) {
        Ok(bins) => bins,
        Err(why) => {
            eprintln!("h7-qa: {why}");
            return ExitCode::from(2);
        }
    };
    let options = runner::Options {
        keep: args.keep,
        settle: std::time::Duration::from_millis(200),
        checkpoints: false,
        reduced_motion: false,
        as_tui: false,
    };
    let mut failed = 0;
    let mut ran = 0;
    for file in files {
        let shown = file.to_string_lossy().replace('\\', "/");
        if (args.filter.as_ref()).is_some_and(|f| !shown.contains(f.as_str())) {
            continue;
        }
        ran += 1;
        let outcome = runner::run(&file, &bins, &options).await;
        if !outcome.passed {
            failed += 1;
        }
        if args.json {
            println!("{}", serde_json::to_string(&outcome).unwrap_or_default());
        } else {
            print(&outcome);
        }
    }
    if !args.json {
        println!("{ran} scenario(s), {failed} failed");
    }
    if failed > 0 || ran == 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn print(outcome: &runner::Outcome) {
    if outcome.passed {
        println!("ok    {} ({} ms)", outcome.name, outcome.ms);
        return;
    }
    println!("FAIL  {} ({})", outcome.name, outcome.file);
    if let Some(failure) = &outcome.failure {
        println!("      step {}: {}", failure.step, failure.why);
        if let Some(expected) = &failure.expected {
            println!("      expected {expected}");
        }
        for got in &failure.got_last {
            println!("      got {got}");
        }
        if !failure.log_last.is_empty() {
            println!("      server.log:");
            for line in &failure.log_last {
                println!("        {line}");
            }
        }
    }
    if let Some(kept) = &outcome.kept {
        println!("      kept {kept}");
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn run_takes_paths_and_flags() {
        let parsed = parse(&args("run a b --json --keep --filter smoke --server s")).unwrap();
        assert_eq!(parsed.paths, [PathBuf::from("a"), PathBuf::from("b")]);
        assert!(parsed.json && parsed.keep);
        assert_eq!(parsed.filter.as_deref(), Some("smoke"));
        assert_eq!(parsed.server, Some(PathBuf::from("s")));
        assert!(parse(&args("run")).is_err());
        assert!(parse(&args("run a --nope")).is_err());
        assert!(parse(&args("walk a")).is_err());
    }
}
