//! spike-bench: runs every spike measurement against one actor runtime
//! and writes the results as one JSON object.
//!
//! ```text
//! spike-bench --runtime {ractor|kameo} --out results.json [--quick]
//!             [--only local,send,syncs,wake,cold,warm,reconnect,startup]
//!             [--fixture PATH] [--work DIR] [--run N]
//! ```
//!
//! The memory and startup phases re-run this binary as `--child <phase>`.
//! The JSON is also printed between `=== RESULT` markers, because a
//! devbox job only returns stdout.

mod phases;
mod rig;
mod stats;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use phases::{Ctx, Res};
use rig::Kind;

const USAGE: &str = "usage: spike-bench --runtime {ractor|kameo} --out FILE [--quick] \
[--only local,send,syncs,wake,cold,warm,reconnect,startup] [--fixture PATH] [--work DIR] [--run N]";

const PHASES: &[&str] = &[
    "local",
    "send",
    "syncs",
    "wake",
    "cold",
    "warm",
    "reconnect",
    "startup",
];

/// Name of the runtime's worker threads, recorded as `meta.measure_thread`.
const WORKER: &str = "bench-worker";

/// The busy-thread counts `send_accepted_*` is measured at.
const BUSY: [usize; 3] = [1, 10, 50];

/// The longest recorded Claude CLI session in the h7-claude fixtures.
const DEFAULT_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../server/h7-claude/tests/fixtures/steer_stop.jsonl"
);

#[derive(Debug)]
struct Args {
    kind: Kind,
    out: Option<PathBuf>,
    quick: bool,
    only: Vec<String>,
    fixture: PathBuf,
    work: Option<PathBuf>,
    run: u32,
    child: Option<String>,
    scan: bool,
}

fn parse(mut it: impl Iterator<Item = String>) -> anyhow::Result<Args> {
    let mut kind = None;
    let mut args = Args {
        kind: Kind::Ractor,
        out: None,
        quick: false,
        only: PHASES.iter().map(|s| (*s).to_owned()).collect(),
        fixture: PathBuf::from(DEFAULT_FIXTURE),
        work: None,
        run: 1,
        child: None,
        scan: false,
    };
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| anyhow::anyhow!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--runtime" => kind = Some(value()?.parse::<Kind>()?),
            "--out" => args.out = Some(value()?.into()),
            "--quick" => args.quick = true,
            "--only" => {
                let list = value()?;
                args.only = list.split(',').map(str::to_owned).collect();
                if let Some(bad) = args.only.iter().find(|p| !PHASES.contains(&p.as_str())) {
                    anyhow::bail!("unknown phase {bad:?}");
                }
            }
            "--fixture" => args.fixture = value()?.into(),
            "--work" => args.work = Some(value()?.into()),
            "--run" => args.run = value()?.parse()?,
            "--child" => args.child = Some(value()?),
            "--scan" => args.scan = true,
            _ => anyhow::bail!("unknown flag {flag:?}"),
        }
    }
    args.kind = kind.ok_or_else(|| anyhow::anyhow!("--runtime is required"))?;
    if args.child.is_none() && args.out.is_none() {
        anyhow::bail!("--out is required");
    }
    if args.child.is_some() && args.work.is_none() {
        anyhow::bail!("--child needs --work");
    }
    Ok(args)
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("spike-bench: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name(WORKER)
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("spike-bench: tokio: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Run on a worker, not on the `block_on` thread: from there every
    // round trip pays a cross-thread wake back to the measuring task,
    // which inflated `local_msg_us_*` about 37x.
    let result = rt.block_on(async move {
        tokio::spawn(run(args))
            .await
            .map_err(anyhow::Error::from)
            .and_then(|r| r)
    });
    // Parked actors and per-connection tasks may still be winding down.
    rt.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("spike-bench: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> anyhow::Result<()> {
    if let Some(which) = &args.child {
        return run_child(which, &args).await;
    }
    let tmp;
    let work = match &args.work {
        Some(w) => {
            std::fs::create_dir_all(w)?;
            w.clone()
        }
        None => {
            tmp = tempfile::tempdir()?;
            tmp.path().to_path_buf()
        }
    };
    anyhow::ensure!(
        args.fixture.is_file(),
        "fixture {} not found",
        args.fixture.display()
    );
    let ctx = Ctx {
        kind: args.kind,
        quick: args.quick,
        fixture: args.fixture.clone(),
        work,
    };
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let load_start = rig::proc_line("/proc/loadavg");
    // Which thread the phases measure from (`WORKER`, not "main").
    let measure_thread = std::thread::current().name().map(str::to_owned);
    let rss = if rig::rss_kb().is_some() {
        "VmRSS after malloc_trim(0)"
    } else {
        "unavailable"
    };

    let mut res = Res::new();
    let want = |p: &str| args.only.iter().any(|o| o == p);
    if want("local") {
        say("local");
        phases::local(&ctx, &mut res).await?;
    }
    if want("send") {
        for n in BUSY {
            say(&format!("send at {n} busy threads"));
            phases::send_accepted(&ctx, n, &mut res).await?;
        }
    }
    if want("syncs") {
        say("syncs");
        phases::syncs(&ctx, &mut res).await?;
    }
    if want("wake") {
        say("wake");
        phases::wake(&ctx, &mut res).await?;
    }
    if want("cold") {
        say("cold");
        phases::cold(&ctx, &mut res).await?;
    }
    if want("warm") {
        say("warm");
        phases::warm(&ctx, &mut res).await?;
    }
    if want("reconnect") {
        say("reconnect");
        phases::reconnect(&ctx, &mut res).await?;
    }
    if want("startup") {
        say("startup");
        phases::startup(&ctx, &mut res).await?;
    }

    let mut doc = Res::new();
    doc.insert("runtime".into(), args.kind.name().into());
    doc.insert("run".into(), args.run.into());
    doc.insert("quick".into(), args.quick.into());
    doc.extend(res);
    doc.insert(
        "meta".into(),
        json!({
            "git_sha": std::env::var("BENCH_SHA").unwrap_or_else(|_| "unknown".into()),
            "nproc": std::thread::available_parallelism().map_or(0, |n| n.get()),
            "kernel": rig::proc_line("/proc/sys/kernel/osrelease"),
            "loadavg_start": load_start,
            "loadavg_end": rig::proc_line("/proc/loadavg"),
            "mailbox": rig::MAILBOX,
            "sync_window_ms": rig::WINDOW.as_millis() as u64,
            "fixture": args.fixture.file_name().map(|f| f.to_string_lossy().into_owned()),
            "counts": phases::counts(&ctx),
            "rss": rss,
            "started_unix": started,
            "phases": args.only,
            "measure_thread": measure_thread,
        }),
    );
    let doc = Value::Object(doc);
    let text = serde_json::to_string_pretty(&doc)? + "\n";
    if let Some(out) = &args.out {
        std::fs::write(out, &text)?;
    }
    print_table(&doc);
    let tag = format!("{}-{}", args.kind.name(), args.run);
    println!("=== RESULT {tag} BEGIN ===\n{text}=== RESULT {tag} END ===");
    Ok(())
}

async fn run_child(which: &str, args: &Args) -> anyhow::Result<()> {
    let ctx = Ctx {
        kind: args.kind,
        quick: args.quick,
        fixture: args.fixture.clone(),
        work: args.work.clone().unwrap_or_default(),
    };
    match which {
        "cold" => phases::print_child(&phases::child_cold(&ctx).await?),
        "warm" => phases::print_child(&phases::child_warm(&ctx).await?),
        "startup" => phases::child_startup(&ctx, args.scan).await?,
        other => anyhow::bail!("unknown child {other:?}"),
    }
    Ok(())
}

fn say(phase: &str) {
    eprintln!("spike-bench: {phase}");
}

fn print_table(doc: &Value) {
    let Some(map) = doc.as_object() else { return };
    let width = map.keys().map(String::len).max().unwrap_or(0);
    for (k, v) in map {
        if k == "meta" {
            continue;
        }
        let shown = match v.as_f64() {
            Some(f) if v.is_f64() => format!("{f:.3}"),
            _ => v.to_string(),
        };
        println!("{k:width$}  {shown}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> anyhow::Result<Args> {
        parse(s.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn parses_a_full_run() {
        let a = args("--runtime kameo --out r.json --quick --run 3 --only send,wake").unwrap();
        assert_eq!(a.kind, Kind::Kameo);
        assert!(a.quick);
        assert_eq!(a.run, 3);
        assert_eq!(a.only, ["send", "wake"]);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(args("--runtime actix --out r.json").is_err());
        assert!(args("--runtime ractor").is_err(), "--out is required");
        assert!(args("--out r.json").is_err(), "--runtime is required");
        assert!(args("--runtime ractor --out r.json --only bogus").is_err());
        assert!(args("--runtime ractor --out r.json --frobnicate").is_err());
        assert!(
            args("--runtime ractor --child cold").is_err(),
            "child needs --work"
        );
    }

    #[test]
    fn default_fixture_exists() {
        assert!(PathBuf::from(DEFAULT_FIXTURE).is_file());
    }
}
