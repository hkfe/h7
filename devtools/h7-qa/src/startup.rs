//! `h7-qa startup`: the server's start, timed in CI (design spec 7.1 and
//! S2), next to `h7-qa perf`'s budget for the plugin runtime alone.
//!
//! Each round starts a real h7-server on a fresh temp home, with the
//! default plugins it seeds and fake-claude (a cold start), stops it, and
//! starts it again on the same home (a warm start). Each time a client
//! that says hello as the TUI does connects, then asks for its first
//! frame (`ui.load`) and the command list (`commands.list`). The time from
//! starting the server to each reply is what counts.
//!
//! - The first frame of a cold start must come within [`COLD_BUDGET`]
//!   (the median of the rounds), so a slow first start of a home (perf-1:
//!   a sync per git hook wrapper before the server listened, 4 to 5 times
//!   slower) fails CI.
//! - The first frame of a warm start must come within [`WARM_BUDGET`].
//!
//! The median is what is gated, and the budgets are loose: a shared CI
//! runner has slow rounds now and then, and the gate is for a start that
//! got several times slower, not a few milliseconds. The p95 and max are
//! reported too. One warm-up round runs first and is not counted.

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use h7_client::{Client, HelloOpts};
use h7_protocol::{ClientKind, transport};
use serde_json::{Value, json};

use crate::runner::TUI_CAPS;
use crate::spawn::{self, Bins, Sandbox};

pub const COLD_BUDGET: Duration = Duration::from_millis(150);
pub const WARM_BUDGET: Duration = Duration::from_millis(120);

/// How long one start may take before the round fails.
const WITHIN: Duration = Duration::from_secs(30);

const USAGE: &str = "usage: h7-qa startup [--server PATH] [--rounds N] [--json]";

#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub server: Option<std::path::PathBuf>,
    pub rounds: usize,
    pub json: bool,
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        server: None,
        rounds: 10,
        json: false,
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--server" => {
                let path = rest
                    .next()
                    .ok_or(format!("--server needs a path\n{USAGE}"))?;
                options.server = Some(path.into());
            }
            "--rounds" => {
                options.rounds = (rest.next())
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .ok_or(format!("--rounds needs a whole number above 0\n{USAGE}"))?;
            }
            "--json" => options.json = true,
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(options)
}

/// One start: the time from starting the server to each step.
#[derive(Debug, Clone, Copy, Default)]
pub struct Start {
    /// It took a connection.
    pub listen: Duration,
    /// Its `hello_ok`.
    pub hello: Duration,
    /// Its `ui.load` reply: the first frame.
    pub frame: Duration,
    /// Its `commands.list` reply.
    pub commands: Duration,
}

/// The median, p95 and max of one step over the rounds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spread {
    pub median: Duration,
    pub p95: Duration,
    pub max: Duration,
}

impl Spread {
    fn of(mut times: Vec<Duration>) -> Spread {
        times.sort();
        let max = times.last().copied().unwrap_or_default();
        // The lower middle of an even count.
        let median = (times.get(times.len().saturating_sub(1) / 2))
            .copied()
            .unwrap_or_default();
        Spread {
            median,
            p95: h7_api::rt::profile::p95(&mut times),
            max,
        }
    }

    fn json(&self) -> Value {
        json!({
            "median_ms": ms(self.median),
            "p95_ms": ms(self.p95),
            "max_ms": ms(self.max),
        })
    }
}

/// Every step of one kind of start, over the rounds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Steps {
    pub listen: Spread,
    pub hello: Spread,
    pub frame: Spread,
    pub commands: Spread,
}

impl Steps {
    fn of(starts: &[Start]) -> Steps {
        let pick = |f: fn(&Start) -> Duration| Spread::of(starts.iter().map(f).collect());
        Steps {
            listen: pick(|s| s.listen),
            hello: pick(|s| s.hello),
            frame: pick(|s| s.frame),
            commands: pick(|s| s.commands),
        }
    }

    fn json(&self, budget: Duration) -> Value {
        json!({
            "listen": self.listen.json(),
            "hello": self.hello.json(),
            "first_frame": self.frame.json(),
            "commands": self.commands.json(),
            "first_frame_budget_ms": ms(budget),
        })
    }
}

/// What the rounds measured.
#[derive(Debug)]
pub struct Outcome {
    pub rounds: usize,
    pub cold: Steps,
    pub warm: Steps,
    /// How many commands the warm start listed: the defaults loaded.
    pub commands: usize,
}

impl Outcome {
    pub fn passed(&self) -> bool {
        self.cold.frame.median <= COLD_BUDGET && self.warm.frame.median <= WARM_BUDGET
    }

    pub fn json(&self) -> Value {
        json!({
            "rounds": self.rounds,
            "cold": self.cold.json(COLD_BUDGET),
            "warm": self.warm.json(WARM_BUDGET),
            "commands": self.commands,
            "passed": self.passed(),
        })
    }

    pub fn text(&self) -> String {
        let mark = |ok: bool| if ok { "ok  " } else { "OVER" };
        let line = |name: &str, steps: &Steps, budget: Duration| {
            format!(
                "{} {name} start  first frame median {:.1} ms (p95 {:.1}, max {:.1}), \
                 budget {} ms; median listen {:.1}, hello {:.1}, commands {:.1}",
                mark(steps.frame.median <= budget),
                ms(steps.frame.median),
                ms(steps.frame.p95),
                ms(steps.frame.max),
                ms(budget),
                ms(steps.listen.median),
                ms(steps.hello.median),
                ms(steps.commands.median),
            )
        };
        format!(
            "{}\n{}\n{} rounds, {} commands",
            line("cold", &self.cold, COLD_BUDGET),
            line("warm", &self.warm, WARM_BUDGET),
            self.rounds,
            self.commands,
        )
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The hello the TUI says: kind `tui`, its capabilities, and the views
/// it draws.
fn tui_hello(home: &std::path::Path) -> Result<HelloOpts, String> {
    let mut opts = HelloOpts::new("h7-qa", env!("CARGO_PKG_VERSION")).kind(ClientKind::Tui);
    if let Some(declaration) = &mut opts.declaration {
        declaration.caps = TUI_CAPS.iter().map(|c| c.to_string()).collect();
        declaration.caps.push(h7_protocol::caps::VIEW.to_string());
        let components: Vec<&String> = h7_protocol::view::components::schema()
            .components
            .keys()
            .collect();
        let view = json!({
            "components": components,
            "surfaces": ["segment", "decoration", "row", "split", "float", "screen"],
            "anim": true,
            "color": "truecolor",
        });
        declaration.view = Some(serde_json::from_value(view).map_err(|e| e.to_string())?);
    }
    opts.key = Some(transport::server_key(home).map_err(|e| e.to_string())?);
    Ok(opts)
}

/// Starts the sandbox's server and times it to its first frame and its
/// command list, then stops it. The number of commands listed.
async fn one_start(sandbox: &mut Sandbox) -> Result<(Start, usize), String> {
    let began = Instant::now();
    sandbox.spawn()?;
    let mut client = loop {
        match Client::connect(&sandbox.endpoint).await {
            Ok(client) => break client,
            Err(e) if began.elapsed() > WITHIN => {
                return Err(format!("the server took no connection: {e}"));
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
        }
    };
    let listen = began.elapsed();
    client.set_wait(WITHIN);
    client
        .hello(tui_hello(&sandbox.home)?)
        .await
        .map_err(|e| format!("hello: {e}"))?;
    let hello = began.elapsed();
    let work = sandbox.work.to_string_lossy().into_owned();
    client
        .request_value(json!({"type": "ui.load", "cwd": work}))
        .await
        .map_err(|e| format!("ui.load: {e}"))?;
    let frame = began.elapsed();
    let listed = client
        .request_value(json!({"type": "commands.list", "cwd": work}))
        .await
        .map_err(|e| format!("commands.list: {e}"))?;
    let commands = began.elapsed();
    let count = listed["result"]["commands"].as_array().map_or(0, Vec::len);
    let _ = client.request_value(json!({"type": "server.stop"})).await;
    drop(client);
    if !sandbox.wait_exit(WITHIN) {
        return Err("the server did not stop".into());
    }
    let start = Start {
        listen,
        hello,
        frame,
        commands,
    };
    Ok((start, count))
}

/// One round: a cold start on a fresh home, then a warm one on it.
async fn round(bins: &Bins) -> Result<(Start, Start, usize), String> {
    let mut sandbox = Sandbox::start(bins, |root| {
        spawn::setup(root, &bins.fake_claude, None, &BTreeMap::new())
    })?;
    let failed = |sandbox: &Sandbox, why: String| {
        format!("{why}\nserver log:\n{}", sandbox.log_tail(20).join("\n"))
    };
    let (cold, _) = match one_start(&mut sandbox).await {
        Ok(done) => done,
        Err(why) => return Err(failed(&sandbox, format!("cold start: {why}"))),
    };
    let (warm, commands) = match one_start(&mut sandbox).await {
        Ok(done) => done,
        Err(why) => return Err(failed(&sandbox, format!("warm start: {why}"))),
    };
    sandbox.kill();
    Ok((cold, warm, commands))
}

/// Runs one warm-up round, then `rounds` counted ones.
pub async fn measure(bins: &Bins, rounds: usize) -> Result<Outcome, String> {
    round(bins).await?;
    let (mut colds, mut warms, mut commands) = (Vec::new(), Vec::new(), 0);
    for _ in 0..rounds {
        let (cold, warm, listed) = round(bins).await?;
        colds.push(cold);
        warms.push(warm);
        commands = listed;
    }
    Ok(Outcome {
        rounds,
        cold: Steps::of(&colds),
        warm: Steps::of(&warms),
        commands,
    })
}

pub async fn run(args: &[String]) -> ExitCode {
    let options = match parse(args) {
        Ok(options) => options,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    let bins = match Bins::find(options.server.clone()) {
        Ok(bins) => bins,
        Err(why) => {
            eprintln!("h7-qa startup: {why}");
            return ExitCode::from(2);
        }
    };
    let outcome = match measure(&bins, options.rounds).await {
        Ok(outcome) => outcome,
        Err(why) => {
            eprintln!("h7-qa startup: {why}");
            return ExitCode::FAILURE;
        }
    };
    if options.json {
        println!("{}", outcome.json());
    } else {
        println!("{}", outcome.text());
    }
    if outcome.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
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
    fn startup_takes_a_server_rounds_and_json() {
        let parsed = parse(&args("--server x/h7-server --rounds 4 --json")).unwrap();
        assert_eq!(
            parsed,
            Options {
                server: Some("x/h7-server".into()),
                rounds: 4,
                json: true,
            }
        );
        assert_eq!(parse(&[]).unwrap().rounds, 10);
        for bad in ["--server", "--rounds", "--rounds 0", "--rounds x", "--nope"] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    fn steps(frame_ms: u64) -> Steps {
        let start = Start {
            frame: Duration::from_millis(frame_ms),
            ..Start::default()
        };
        Steps::of(&[start])
    }

    #[test]
    fn a_first_frame_over_either_budget_fails() {
        let outcome = |cold, warm| Outcome {
            rounds: 1,
            cold: steps(cold),
            warm: steps(warm),
            commands: 0,
        };
        let cold = COLD_BUDGET.as_millis() as u64;
        let warm = WARM_BUDGET.as_millis() as u64;
        assert!(outcome(cold, warm).passed());
        assert!(!outcome(cold + 1, 1).passed());
        assert!(!outcome(1, warm + 1).passed());
        let json = outcome(cold + 1, 1).json();
        assert_eq!(json["passed"], false);
        assert_eq!(json["cold"]["first_frame"]["median_ms"], (cold + 1) as f64);
    }

    #[test]
    fn the_median_of_twenty_starts_is_the_tenth_and_the_p95_the_nineteenth() {
        let starts: Vec<Start> = (1..=20)
            .rev()
            .map(|n| Start {
                frame: Duration::from_millis(n),
                ..Start::default()
            })
            .collect();
        let steps = Steps::of(&starts);
        assert_eq!(steps.frame.median, Duration::from_millis(10));
        assert_eq!(steps.frame.p95, Duration::from_millis(19));
        assert_eq!(steps.frame.max, Duration::from_millis(20));
    }
}
